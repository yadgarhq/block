//! The five `BlockService` handlers. Each runs under one telemetry `Call`
//! (D67), so every call, success or failure, emits exactly one record. What
//! they call is in the parent module and in `keyed`.

use tonic::{Request, Response, Status};
use yadgar_dial::Deadline;
use yadgar_telemetry::estimator::Class;
use yadgar_telemetry::grpc::status_name;
use yadgar_telemetry::observe::{Call, Outcome};
use yadgar_telemetry::pb::yadgar::telemetry::v1::Kind;

use super::{bounds, passthrough, tel_scope, Block};
use crate::pb::yadgar::block::v1 as db;
use crate::pb::yadgar::blockapi::v1 as api;
use crate::pb::yadgar::blockapi::v1::block_service_server::BlockService;

/// The service name every record carries.
const SERVICE: &str = "block";

/// The outcome of a call that answers one message.
fn one<T: prost::Message + std::fmt::Debug>(r: &T, rows: u32) -> Outcome {
    Outcome {
        status: "OK",
        payload: format!("{r:?}"),
        encoded_bytes: Some(r.encoded_len() as u64),
        class: Class::Envelope,
        rows,
        ..Default::default()
    }
}

#[tonic::async_trait]
impl BlockService for Block {
    async fn create_block(
        &self,
        request: Request<api::CreateBlockRequest>,
    ) -> Result<Response<api::CreateBlockResponse>, Status> {
        let deadline = Deadline::of(&request);
        let req = request.into_inner();
        let call = Call::start(
            SERVICE,
            "CreateBlock",
            Kind::Write,
            tel_scope(req.scope.as_ref()),
        );
        call.run(
            async move {
                // Every bound before any upstream call (plan, "Fields and bounds").
                bounds::check_key(&req.idempotency)?;
                bounds::check_name(&req.name)?;
                bounds::check_byte_cap(req.byte_cap, true)?;
                bounds::check_content(&req.content, bounds::create_cap(req.byte_cap))?;
                // No level: `block-db` makes a USER row (ADR-1688).
                let request = db::CreateBlockRequest {
                    idempotency: req.idempotency,
                    scope: req.scope,
                    name: req.name,
                    byte_cap: req.byte_cap,
                    content: req.content,
                };
                let created = deadline
                    .call(self.ceiling, tonic::Request::new(request), |r| {
                        let mut db = self.db.clone();
                        async move { db.create_block(r).await }
                    })
                    .await
                    .map_err(|e| passthrough(e, "create"))?
                    .into_inner();
                Ok(api::CreateBlockResponse { meta: created.meta })
            },
            |r| one(r, 1),
            status_name,
        )
        .await
        .map(Response::new)
    }

    /// The resolved set (ADR-1687): one `ResolveBlocks`, returned unchanged.
    /// Ambiguity is data in the answer, never a refusal (ADR-1691).
    async fn read_blocks(
        &self,
        request: Request<api::ReadBlocksRequest>,
    ) -> Result<Response<api::ReadBlocksResponse>, Status> {
        let deadline = Deadline::of(&request);
        let req = request.into_inner();
        let call = Call::start(
            SERVICE,
            "ReadBlocks",
            Kind::Read,
            tel_scope(req.scope.as_ref()),
        );
        call.run(
            async move {
                let request = db::ResolveBlocksRequest { scope: req.scope };
                let resolved = deadline
                    .call(self.ceiling, tonic::Request::new(request), |r| {
                        let mut db = self.db.clone();
                        async move { db.resolve_blocks(r).await }
                    })
                    .await
                    .map_err(|e| passthrough(e, "read"))?
                    .into_inner();
                Ok(api::ReadBlocksResponse {
                    blocks: resolved.blocks,
                    ambiguous: resolved.ambiguous,
                })
            },
            |r| one(r, r.blocks.len() as u32),
            status_name,
        )
        .await
        .map(Response::new)
    }

    /// The caller's blocks across projects and levels (ADR-1692): one
    /// `ListBlocks`, passed through.
    async fn find_blocks(
        &self,
        request: Request<api::FindBlocksRequest>,
    ) -> Result<Response<api::FindBlocksResponse>, Status> {
        let deadline = Deadline::of(&request);
        let req = request.into_inner();
        let call = Call::start(
            SERVICE,
            "FindBlocks",
            Kind::Read,
            tel_scope(req.scope.as_ref()),
        );
        call.run(
            async move {
                // The public API names no level: a listing shows every level
                // in reach.
                let request = db::ListBlocksRequest {
                    scope: req.scope,
                    level: 0,
                    page_size: req.page_size,
                    page_token: req.page_token,
                };
                let found = deadline
                    .call(self.ceiling, tonic::Request::new(request), |r| {
                        let mut db = self.db.clone();
                        async move { db.list_blocks(r).await }
                    })
                    .await
                    .map_err(|e| passthrough(e, "find"))?
                    .into_inner();
                Ok(api::FindBlocksResponse {
                    blocks: found.blocks,
                    next_page_token: found.next_page_token,
                })
            },
            |r| one(r, r.blocks.len() as u32),
            status_name,
        )
        .await
        .map(Response::new)
    }

    async fn edit_block(
        &self,
        request: Request<api::EditBlockRequest>,
    ) -> Result<Response<api::EditBlockResponse>, Status> {
        let deadline = Deadline::of(&request);
        let req = request.into_inner();
        let call = Call::start(
            SERVICE,
            "EditBlock",
            Kind::Write,
            tel_scope(req.scope.as_ref()),
        );
        call.run(self.edit(req, deadline), |r| one(r, 1), status_name)
            .await
            .map(Response::new)
    }

    async fn remove_block(
        &self,
        request: Request<api::RemoveBlockRequest>,
    ) -> Result<Response<api::RemoveBlockResponse>, Status> {
        let deadline = Deadline::of(&request);
        let req = request.into_inner();
        let call = Call::start(
            SERVICE,
            "RemoveBlock",
            Kind::Write,
            tel_scope(req.scope.as_ref()),
        );
        call.run(
            self.remove(req, deadline),
            // The response is empty; the call still costs time and is counted.
            |_| Outcome {
                status: "OK",
                rows: 1,
                ..Default::default()
            },
            status_name,
        )
        .await
        .map(Response::new)
    }
}
