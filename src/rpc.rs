//! RPC dispatcher (Go: dispatchRPC). The browser UI calls POST /rpc {method,args:[...]}
//! and expects {status:"success",result:...} or {status:"error",error:"..."}.
//! Each module exposes `dispatch(ctx, method, args) -> Option<Res>`.
use crate::error::{AppError, Res};
use crate::state::Ctx;
use crate::util::*;
use serde_json::{json, Value};

pub fn dispatch(ctx: &Ctx, method: &str, args: &[Value]) -> Res {
    match method {
        "getDataVersion" => return Ok(json!({"status":"success","version":crate::state::data_version()})),
        "authenticateUser" => return crate::auth::authenticate_user(ctx, &arg_str(args, 0), &arg_str(args, 1)),
        "restoreSession" => return crate::auth::restore_session(ctx, &arg_str(args, 0), &arg_str(args, 1)),
        "invalidateUserSession" => {
            crate::auth::invalidate_user_session(ctx, &arg_str(args, 0));
            return Ok(ok_status());
        }
        _ => {}
    }
    let mods: [fn(&Ctx, &str, &[Value]) -> Option<Res>; 12] = [
        crate::users::dispatch,
        crate::projects::dispatch,
        crate::departments::dispatch,
        crate::incidents::dispatch,
        crate::delete_requests::dispatch,
        crate::vault::dispatch,
        crate::workflow::dispatch,
        crate::license::dispatch,
        crate::files::dispatch,
        crate::backup::dispatch,
        crate::notifications::dispatch,
        crate::sysstatus::dispatch,
    ];
    for m in mods {
        if let Some(r) = m(ctx, method, args) {
            return r;
        }
    }
    if let Some(r) = crate::features::dispatch(ctx, method, args) {
        return r;
    }
    if let Some(r) = crate::schema::dispatch(ctx, method, args) {
        return r;
    }
    if let Some(r) = crate::perf::dispatch(ctx, method, args) {
        return r;
    }
    if let Some(r) = crate::updater::dispatch(ctx, method, args) {
        return r;
    }
    Err(AppError(format!("unknown method: {}", method)))
}

pub fn response(r: Res) -> Value {
    match r {
        Ok(v) => json!({"status":"success","result":v}),
        Err(e) => json!({"status":"error","error":e.0}),
    }
}
