//! Account provisioning, opaque sessions, and single-use farm invitations.

use rhizome::{
  Database,
  access::Role,
  account::AccountError,
  farm::{Area, FarmDetails, Position, UnitOfArea},
};
use uuid::Uuid;

const PASSWORD: &str = "a sufficiently long password";

#[test]
fn passwords_and_bearer_tokens_are_not_persisted_as_secrets() {
  let mut db = Database::open(":memory:").unwrap();
  db.initialize().unwrap();
  let profile = db
    .register_account(" Alice ", " ALICE@example.org ", PASSWORD)
    .unwrap();
  assert_eq!(profile.name, "Alice");
  assert!(matches!(
    db.register_account("Other", "alice@example.org", PASSWORD),
    Err(AccountError::EmailInUse)
  ));
  assert!(matches!(
    db.sign_in("alice@example.org", "a different long password"),
    Err(AccountError::Denied)
  ));
  let account: String = db
    .connection()
    .query_row("SELECT password_hash FROM accounts", [], |row| row.get(0))
    .unwrap();
  assert!(account.starts_with("pbkdf2-sha256$600000$"));
  assert!(!account.contains(PASSWORD));
  let first = db.sign_in("alice@example.org", PASSWORD).unwrap();
  let second = db.sign_in("ALICE@example.org", PASSWORD).unwrap();
  assert_eq!(
    db.current_user(first.token.expose()).unwrap(),
    Some(profile)
  );
  assert!(!format!("{first:?}").contains(first.token.expose()));
  let stored: String = db
    .connection()
    .query_row("SELECT token_hash FROM auth_tokens LIMIT 1", [], |row| {
      row.get(0)
    })
    .unwrap();
  assert_eq!(stored.len(), 64);
  assert_ne!(stored, first.token.expose());
  db.sign_out(first.token.expose()).unwrap();
  db.sign_out_everywhere(first.token.expose()).unwrap();
  assert!(db.current_user(second.token.expose()).unwrap().is_some());
  db.sign_out_everywhere(second.token.expose()).unwrap();
  assert_eq!(db.current_user(first.token.expose()).unwrap(), None);
  assert_eq!(db.current_user(second.token.expose()).unwrap(), None);
}

#[test]
fn bootstrap_and_invitation_redemption_are_single_use() {
  let dir = tempfile::tempdir().unwrap();
  let path = dir.path().join("accounts.sqlite");
  let mut db = Database::open(&path).unwrap();
  db.initialize().unwrap();
  let farm = farm(&db);
  let owner = db
    .bootstrap_account(farm, "Owner", "owner@example.org", PASSWORD)
    .unwrap();
  assert!(matches!(
    db.bootstrap_account(farm, "Other", "other@example.org", PASSWORD),
    Err(AccountError::Denied)
  ));
  let mut owner_db = Database::open_as(&path, &owner.id.to_string()).unwrap();
  let invite = owner_db
    .issue_invitation(
      owner.id,
      farm,
      "member@example.org",
      " Member ",
      Role::Editor,
    )
    .unwrap();
  assert!(matches!(
    owner_db.issue_invitation(
      owner.id,
      farm,
      "MEMBER@example.org",
      "Member",
      Role::Editor
    ),
    Err(AccountError::InvitationExists)
  ));
  assert!(matches!(
    db.redeem_invitation(invite.token.expose(), "short"),
    Err(AccountError::InvalidPassword)
  ));
  let member = db
    .redeem_invitation(invite.token.expose(), PASSWORD)
    .unwrap();
  assert_eq!(member.name, "Member");
  assert!(matches!(
    db.redeem_invitation(invite.token.expose(), PASSWORD),
    Err(AccountError::Denied)
  ));
  let role: String = db
    .connection()
    .query_row(
      "SELECT role FROM farm_memberships WHERE farm_id = ?1 AND user_id = ?2",
      [farm.to_string(), member.id.to_string()],
      |row| row.get(0),
    )
    .unwrap();
  assert_eq!(role, "Editor");
  let mut editor_db = Database::open_as(&path, &member.id.to_string()).unwrap();
  assert!(matches!(
    editor_db.issue_invitation(
      member.id,
      farm,
      "another@example.org",
      "Another",
      Role::Viewer
    ),
    Err(AccountError::Access(_))
  ));
}

#[allow(clippy::unwrap_used)]
fn farm(db: &Database) -> Uuid {
  db.register_farm(
    FarmDetails::new(
      "North",
      Position::new(0.0, 0.0, None).unwrap(),
      Area::new(1.0, UnitOfArea::Acres).unwrap(),
    )
    .unwrap(),
  )
  .unwrap()
  .id
}

#[test]
fn expired_sessions_and_invitations_cannot_be_used() {
  let dir = tempfile::tempdir().unwrap();
  let path = dir.path().join("expiry.sqlite");
  let mut db = Database::open(&path).unwrap();
  db.initialize().unwrap();
  let farm = farm(&db);
  let owner = db
    .bootstrap_account(farm, "Owner", "owner@example.org", PASSWORD)
    .unwrap();
  let signed_in = db.sign_in("owner@example.org", PASSWORD).unwrap();
  assert_eq!(
    signed_in.expires_at - signed_in.issued_at,
    chrono::TimeDelta::hours(12)
  );
  db.connection()
    .execute("UPDATE auth_tokens SET expires_at = issued_at", [])
    .unwrap();
  assert_eq!(db.current_user(signed_in.token.expose()).unwrap(), None);
  assert_eq!(db.current_user("malformed").unwrap(), None);

  let mut owner_db = Database::open_as(&path, &owner.id.to_string()).unwrap();
  let invitation = owner_db
    .issue_invitation(
      owner.id,
      farm,
      "later@example.org",
      "Later",
      Role::Viewer,
    )
    .unwrap();
  assert_eq!(
    invitation.expires_at - invitation.issued_at,
    chrono::TimeDelta::days(7)
  );
  let stored: String = db
    .connection()
    .query_row("SELECT token_hash FROM invitations", [], |row| row.get(0))
    .unwrap();
  assert_eq!(stored.len(), 64);
  assert_ne!(stored, invitation.token.expose());
  db.connection()
    .execute("UPDATE invitations SET expires_at = issued_at", [])
    .unwrap();
  assert!(matches!(
    db.redeem_invitation(invitation.token.expose(), PASSWORD),
    Err(AccountError::Denied)
  ));
  assert!(
    owner_db
      .issue_invitation(
        owner.id,
        farm,
        "later@example.org",
        "Later",
        Role::Viewer
      )
      .is_ok()
  );
}

#[test]
fn profile_edits_use_an_expected_snapshot() {
  use rhizome::user::UserError;

  let mut db = Database::open(":memory:").unwrap();
  db.initialize().unwrap();
  let id = db.register_user("Alice").unwrap();
  let profile = db.get_user(id).unwrap().unwrap();
  let revision = db.edit_user(&profile, " Alice Grower ").unwrap();
  assert_eq!(revision.name, "Alice Grower");
  assert_eq!(db.get_user(id).unwrap(), Some(revision));
  assert!(matches!(
    db.edit_user(&profile, "Stale"),
    Err(UserError::Conflict)
  ));
}
