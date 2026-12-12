use crate::UserView;
use serde::{Deserialize, Serialize};
use uuid::Uuid;

pub const DIRECTORY_PATH: &str = "/api/v1/directory";
pub const DIRECT_ROOM_PATH: &str = "/api/v1/rooms/direct";
pub const PROFILE_AVATAR_PATH: &str = "/api/v1/profile/avatar";
pub const AVATAR_BASE64_LIMIT: usize = 6144;

#[derive(Clone, Debug, Default, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct UserProfile {
    pub organization_id: Option<Uuid>,
    pub email: Option<String>,
    pub job_grade: Option<String>,
    pub position: Option<String>,
    pub bio: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize, Serialize)]
pub struct DirectoryMember {
    #[serde(flatten)]
    pub user: UserView,
    pub profile: UserProfile,
    #[serde(rename = "avatarJpeg", default, skip_serializing_if = "Option::is_none")]
    pub avatar_jpeg: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Organization {
    pub organization_id: Uuid,
    #[serde(flatten)]
    pub details: OrganizationDetails,
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct OrganizationDetails {
    pub parent_id: Option<Uuid>,
    pub name: String,
    pub sort_order: i32,
    pub active: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize, Serialize)]
pub struct DirectorySnapshot {
    pub organizations: Vec<Organization>,
    pub members: Vec<DirectoryMember>,
}

#[derive(Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DirectRoomQuery {
    pub peer_user_id: Uuid,
}

pub const PROFILE_IMAGE_MAX_BYTES: usize = 10 * 1024 * 1024;
pub const PROFILE_IMAGE_PAYLOAD_LIMIT: usize = PROFILE_IMAGE_MAX_BYTES + AVATAR_BASE64_LIMIT + 1;
pub const PROFILE_AVATAR_UPLOAD_PATH: &str = "/api/v1/profile/avatar/original";
pub const USER_PROFILE_IMAGE_ROUTE: &str = "/api/v1/directory/members/{id}/avatar/original";
pub const ROOM_PROFILE_IMAGE_ROUTE: &str = "/api/v1/rooms/{id}/cover/original";
pub const ROOM_PROFILE_UPLOAD_ROUTE: &str = "/api/v1/rooms/{id}/cover/original/{command_id}";
