use crate::{OrganizationDetails, Role, RoomKind, Seq, UserProfile, UserView};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

#[derive(Clone, Copy, Debug, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum AdminResource {
    Users,
    Sessions,
    Rooms,
    Audit,
    Errors,
}

impl AdminResource {
    pub fn path(self) -> &'static str {
        match self {
            Self::Users => "users",
            Self::Sessions => "sessions",
            Self::Rooms => "rooms",
            Self::Audit => "audit",
            Self::Errors => "errors",
        }
    }
}

#[derive(Deserialize, Serialize)]
#[serde(
    tag = "action",
    rename_all = "snake_case",
    rename_all_fields = "camelCase"
)]
pub enum AdminRequest {
    Status,
    List {
        resource: AdminResource,
        cursor: Option<String>,
    },
    UpdateUser {
        user_id: Uuid,
        changes: AdminUserPatch,
    },
    CreateUser {
        user: AdminUserCreate,
    },
    ResetPassword {
        user_id: Uuid,
        changes: AdminPasswordReset,
    },
    Organizations,
    CreateOrganization {
        organization: OrganizationDetails,
    },
    UpdateOrganization {
        organization_id: Uuid,
        organization: OrganizationDetails,
    },
    DeleteOrganization {
        organization_id: Uuid,
        changes: AdminOrganizationDelete,
    },
    RevokeSession {
        session_id: Uuid,
    },
    UpdateRoom {
        room_id: Uuid,
        changes: AdminRoomPatch,
    },
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AdminPage<T> {
    pub items: Vec<T>,
    pub next_cursor: Option<String>,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AdminStatus {
    pub uptime_seconds: Seq,
    pub cpu_percent: f32,
    pub ram_used_bytes: Seq,
    pub disk_used_bytes: Seq,
    pub disk_total_bytes: Seq,
    pub database_ok: bool,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct AdminUser {
    #[serde(flatten)]
    pub user: UserView,
    pub disabled: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub login: Option<String>,
    #[serde(default)]
    pub profile: UserProfile,
}

#[derive(Debug, Default, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AdminUserPatch {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub role: Option<Role>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub disabled: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub display_name: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub profile: Option<UserProfile>,
}

#[derive(Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AdminUserCreate {
    pub login: String,
    pub display_name: String,
    pub password: String,
    pub role: Role,
    #[serde(default)]
    pub profile: UserProfile,
}

#[derive(Deserialize, Serialize)]
pub struct AdminPasswordReset {
    pub password: String,
}

#[derive(Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AdminOrganizationDelete {
    pub move_members_to: Option<Uuid>,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AdminSession {
    pub session_id: Uuid,
    pub user_id: Uuid,
    pub expires_at: String,
    pub connected: bool,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AdminRoom {
    pub room_id: Uuid,
    pub kind: RoomKind,
    pub name: String,
    pub archived: bool,
    pub member_count: usize,
}

#[derive(Debug, Deserialize, Serialize)]
pub struct AdminRoomPatch {
    pub archived: bool,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AdminAudit {
    pub audit_id: Uuid,
    pub actor_user_id: Uuid,
    pub action: String,
    pub target_id: Uuid,
    pub occurred_at: String,
    pub result: String,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AdminError {
    pub error_id: Uuid,
    pub occurred_at: String,
    pub method: String,
    pub route: String,
    pub status: u16,
}
