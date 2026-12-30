//! `DbStub`: an in-process `BlockDbService` on loopback that records every
//! call (plan, B5: "`DbStub` records every call; key `k1` unless stated").
//! `block-db`'s own suite tests the SQL, the resolution order and the budget.
//! What `block` is held to is what it SENDS and what it does with the ANSWER,
//! so the stub records every request and answers as scripted: the scripted
//! outcome of each RPC, or its default response when the script holds none.

use std::sync::{Arc, Mutex};
use std::time::Duration;

use sha2::{Digest, Sha256};
use tonic::{Code, Request, Response, Status};
use yadgar_block::pb::yadgar::block::v1 as db;
use yadgar_block::pb::yadgar::block::v1::block_db_service_server::{
    BlockDbService, BlockDbServiceServer,
};
use yadgar_block::pb::yadgar::blockapi::v1::block_service_client::BlockServiceClient;
use yadgar_block::pb::yadgar::blockapi::v1::block_service_server::BlockServiceServer;
use yadgar_block::pb::yadgar::common::v1 as common;
use yadgar_block::service::Block;

/// A scripted outcome: an answer, or a status with its code and message.
pub type Canned<T> = Result<T, (Code, String)>;

/// Every request the stub received, per RPC, in arrival order.
#[derive(Default)]
pub struct Seen {
    pub create: Vec<db::CreateBlockRequest>,
    pub get: Vec<db::GetBlockRequest>,
    pub list: Vec<db::ListBlocksRequest>,
    pub resolve: Vec<db::ResolveBlocksRequest>,
    pub update: Vec<db::UpdateBlockRequest>,
    pub delete: Vec<db::DeleteBlockRequest>,
    pub lookup: Vec<db::LookupWriteRequest>,
    pub sync: Vec<db::SyncBlocksRequest>,
    /// The RPC name of every call, in arrival order.
    pub order: Vec<&'static str>,
}

impl Seen {
    /// How many calls reached the stub, over every RPC.
    pub fn calls(&self) -> usize {
        self.order.len()
    }
}

#[derive(Default, Clone)]
pub struct Script {
    pub create: Option<Canned<db::CreateBlockResponse>>,
    pub get: Option<Canned<db::GetBlockResponse>>,
    pub list: Option<Canned<db::ListBlocksResponse>>,
    pub resolve: Option<Canned<db::ResolveBlocksResponse>>,
    pub update: Option<Canned<db::UpdateBlockResponse>>,
    pub delete: Option<Canned<db::DeleteBlockResponse>>,
    pub lookup: Option<Canned<db::LookupWriteResponse>>,
    pub sync: Option<Canned<db::SyncBlocksResponse>>,
    /// Wait this long before answering any call.
    pub delay: Option<Duration>,
}

pub struct DbStub {
    script: Script,
    seen: Arc<Mutex<Seen>>,
}

impl DbStub {
    async fn arrive(&self, rpc: &'static str) {
        self.seen.lock().unwrap().order.push(rpc);
        if let Some(delay) = self.script.delay {
            tokio::time::sleep(delay).await;
        }
    }
}

fn answer<T: Clone + Default>(canned: &Option<Canned<T>>) -> Result<Response<T>, Status> {
    match canned {
        Some(Ok(value)) => Ok(Response::new(value.clone())),
        Some(Err((code, message))) => Err(Status::new(*code, message.clone())),
        None => Ok(Response::new(T::default())),
    }
}

#[tonic::async_trait]
impl BlockDbService for DbStub {
    async fn create_block(
        &self,
        request: Request<db::CreateBlockRequest>,
    ) -> Result<Response<db::CreateBlockResponse>, Status> {
        self.arrive("CreateBlock").await;
        self.seen.lock().unwrap().create.push(request.into_inner());
        answer(&self.script.create)
    }

    async fn get_block(
        &self,
        request: Request<db::GetBlockRequest>,
    ) -> Result<Response<db::GetBlockResponse>, Status> {
        self.arrive("GetBlock").await;
        self.seen.lock().unwrap().get.push(request.into_inner());
        answer(&self.script.get)
    }

    async fn list_blocks(
        &self,
        request: Request<db::ListBlocksRequest>,
    ) -> Result<Response<db::ListBlocksResponse>, Status> {
        self.arrive("ListBlocks").await;
        self.seen.lock().unwrap().list.push(request.into_inner());
        answer(&self.script.list)
    }

    async fn resolve_blocks(
        &self,
        request: Request<db::ResolveBlocksRequest>,
    ) -> Result<Response<db::ResolveBlocksResponse>, Status> {
        self.arrive("ResolveBlocks").await;
        self.seen.lock().unwrap().resolve.push(request.into_inner());
        answer(&self.script.resolve)
    }

    async fn update_block(
        &self,
        request: Request<db::UpdateBlockRequest>,
    ) -> Result<Response<db::UpdateBlockResponse>, Status> {
        self.arrive("UpdateBlock").await;
        self.seen.lock().unwrap().update.push(request.into_inner());
        answer(&self.script.update)
    }

    async fn delete_block(
        &self,
        request: Request<db::DeleteBlockRequest>,
    ) -> Result<Response<db::DeleteBlockResponse>, Status> {
        self.arrive("DeleteBlock").await;
        self.seen.lock().unwrap().delete.push(request.into_inner());
        answer(&self.script.delete)
    }

    async fn lookup_write(
        &self,
        request: Request<db::LookupWriteRequest>,
    ) -> Result<Response<db::LookupWriteResponse>, Status> {
        self.arrive("LookupWrite").await;
        self.seen.lock().unwrap().lookup.push(request.into_inner());
        answer(&self.script.lookup)
    }

    async fn sync_blocks(
        &self,
        request: Request<db::SyncBlocksRequest>,
    ) -> Result<Response<db::SyncBlocksResponse>, Status> {
        self.arrive("SyncBlocks").await;
        self.seen.lock().unwrap().sync.push(request.into_inner());
        answer(&self.script.sync)
    }
}

/// Serve a `DbStub` on loopback and return its port and its record.
///
/// Bind FIRST, then serve the bound listener: picking a port and reopening it
/// leaves a window in which something else takes it.
pub async fn serve(script: Script) -> (u16, Arc<Mutex<Seen>>) {
    let seen = Arc::new(Mutex::new(Seen::default()));
    let stub = DbStub {
        script,
        seen: seen.clone(),
    };
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
        .await
        .expect("a loopback port");
    let port = listener.local_addr().expect("the bound address").port();
    tokio::spawn(async move {
        let _ = tonic::transport::Server::builder()
            .add_service(BlockDbServiceServer::new(stub))
            .serve_with_incoming(tokio_stream::wrappers::TcpListenerStream::new(listener))
            .await;
    });
    (port, seen)
}

/// A `Block` wired to a `DbStub` through the same `upstream::connect` the
/// binary dials with, cleartext, with the chart's default 14 s ceiling.
pub async fn wire(script: Script) -> (Block, Arc<Mutex<Seen>>) {
    let (port, seen) = serve(script).await;
    let ceiling = Duration::from_secs(14);
    let channel = yadgar_block::upstream::connect("127.0.0.1", port, None, ceiling)
        .await
        .expect("a cleartext loopback dial is a valid configuration");
    (Block::new(channel, ceiling), seen)
}

/// Serve `block` itself on loopback, wired to a `DbStub`, and dial it, so a
/// caller's `grpc-timeout` reaches the handler as a real header.
pub async fn client(
    script: Script,
) -> (
    BlockServiceClient<tonic::transport::Channel>,
    Arc<Mutex<Seen>>,
) {
    let (service, seen) = wire(script).await;
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
        .await
        .expect("a loopback port");
    let addr = listener.local_addr().expect("the bound address");
    tokio::spawn(async move {
        let _ = tonic::transport::Server::builder()
            .add_service(BlockServiceServer::new(service))
            .serve_with_incoming(tokio_stream::wrappers::TcpListenerStream::new(listener))
            .await;
    });
    let client = BlockServiceClient::connect(format!("http://{addr}"))
        .await
        .expect("block accepted the connection");
    (client, seen)
}

/// The scope every test call carries.
pub fn scope() -> Option<common::Scope> {
    Some(common::Scope {
        user_id: "yadgar:user:u1".into(),
        project_id: "yadgar:project:p1".into(),
        team_ids: vec!["yadgar:team:t1".into()],
        ..Default::default()
    })
}

/// An idempotency key.
pub fn key(k: &str) -> Option<common::Idempotency> {
    Some(common::Idempotency { key: k.into() })
}

/// A stored row as `block-db` returns it: id `yadgar:block:<name>`, a cap of
/// 2,048 bytes, and the SHA-256 of `content`. Its origin is the one a row at
/// `level` has unless stated ([`seeded_row`]): USER at USER, SYSTEM at
/// SYSTEM, GOVERNED at ORG and TEAM.
pub fn row(name: &str, level: common::Level, version: u64, content: &str) -> db::Block {
    let origin = match level {
        common::Level::User => common::Origin::User,
        common::Level::System => common::Origin::System,
        common::Level::Org | common::Level::Team => common::Origin::Governed,
        common::Level::Unspecified => common::Origin::Unspecified,
    };
    seeded_row(name, level, origin, version, content)
}

/// [`row`], with its origin stated: a STARTER row sits at level SYSTEM.
pub fn seeded_row(
    name: &str,
    level: common::Level,
    origin: common::Origin,
    version: u64,
    content: &str,
) -> db::Block {
    db::Block {
        meta: Some(common::Meta {
            id: format!("yadgar:block:{name}"),
            version,
            ..Default::default()
        }),
        level: level as i32,
        name: name.to_string(),
        byte_cap: 2_048,
        content: content.to_string(),
        content_sha256: Sha256::digest(content.as_bytes()).to_vec(),
        origin: origin as i32,
        shadowed_by: common::Level::Unspecified as i32,
    }
}

/// A `GetBlock` answer holding `row`.
pub fn got(row: db::Block) -> Option<Canned<db::GetBlockResponse>> {
    Some(Ok(db::GetBlockResponse { block: Some(row) }))
}
