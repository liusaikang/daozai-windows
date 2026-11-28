//! 媒体后台任务的进程级上限。
use std::{sync::{atomic::{AtomicUsize,Ordering},Mutex},time::Instant};

pub struct Lane { pub name:&'static str, limit:usize, active:AtomicUsize }
impl Lane {
    pub const fn new(name:&'static str,limit:usize)->Self{Self{name,limit,active:AtomicUsize::new(0)}}
    pub fn acquire(&'static self)->Option<Lease>{
        if self.active.fetch_update(Ordering::AcqRel,Ordering::Relaxed,|n|(n<self.limit).then_some(n+1)).is_err(){return None;}
        Some(Lease(self))
    }
    pub fn spawn(&'static self,run:impl FnOnce()+Send+'static)->Option<std::thread::JoinHandle<()>>{
        self.acquire()?.spawn(run)
    }
    pub fn active(&self)->usize{self.active.load(Ordering::Acquire)}
}
pub struct Lease(&'static Lane);
impl Lease {
    pub fn spawn(self,run:impl FnOnce()+Send+'static)->Option<std::thread::JoinHandle<()>>{
        std::thread::Builder::new().name(self.0.name.into()).spawn(move||{let _lease=self;run();}).ok()
    }
}
impl Drop for Lease {fn drop(&mut self){self.0.active.fetch_sub(1,Ordering::Release);}}

pub static POLLER:Lane=Lane::new("daozai-media",1);
// 允许旧实例正在退出与新实例短暂交接；阻塞任务跨缓存重建仍受此上限约束。
pub static ARTWORK:Lane=Lane::new("daozai-artwork",2);
pub static COVER:Lane=Lane::new("daozai-cover",2);
pub static LYRICS:Lane=Lane::new("daozai-lyrics",1);
pub static NATIVE_LYRICS:Lane=Lane::new("daozai-native-lyrics",2);
pub static CONTROL:Lane=Lane::new("daozai-control",1);
/// 音量混合器读写；驱动卡住时最多占住这一个线程。
pub static VOLUME:Lane=Lane::new("daozai-volume",1);
pub static ASYNC:Lane=Lane::new("winrt-request",4);
pub static ASYNC_ARTWORK:Lane=Lane::new("winrt-artwork",2);
struct Pending { _lease:Lease, ready:Box<dyn Fn()->bool+Send>, after:Instant }
pub struct PendingRequests(Mutex<Vec<Pending>>);
impl PendingRequests {
    pub const fn new()->Self{Self(Mutex::new(Vec::new()))}
    pub fn retain(&self,lease:Lease,ready:impl Fn()->bool+Send+'static,after:Instant){
        self.0.lock().unwrap_or_else(|e|e.into_inner()).push(Pending{_lease:lease,ready:Box::new(ready),after});
    }
    pub fn reap(&self,now:Instant){self.0.lock().unwrap_or_else(|e|e.into_inner()).retain(|pending|now<pending.after || !(pending.ready)());}
}
pub static PENDING:PendingRequests=PendingRequests::new();

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;
    #[test]
    fn blocked_jobs_have_a_process_wide_bound_and_release_their_slots(){
        static LANE:Lane=Lane::new("resource-test",2);
        let (tx,rx)=std::sync::mpsc::channel::<()>();let (tx2,rx2)=std::sync::mpsc::channel::<()>();
        let a=LANE.spawn(move||{let _=rx.recv();}).unwrap();let b=LANE.spawn(move||{let _=rx2.recv();}).unwrap();
        for _ in 0..10_000 {assert!(LANE.spawn(||panic!("不得启动额外任务")).is_none());}
        assert_eq!(LANE.active(),2);drop((tx,tx2));a.join().unwrap();b.join().unwrap();
        assert_eq!(LANE.active(),0);LANE.spawn(||{}).unwrap().join().unwrap();
    }
    #[test]
    fn cancellation_does_not_release_a_still_running_request(){
        static LANE:Lane=Lane::new("async-test",1);
        let pending=PendingRequests::new();let completed=std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        let flag=completed.clone();let now=Instant::now();
        pending.retain(LANE.acquire().unwrap(),move||flag.load(Ordering::Relaxed),now+Duration::from_secs(30));
        for second in 0..120 {pending.reap(now+Duration::from_secs(second));assert!(LANE.acquire().is_none());}
        completed.store(true,Ordering::Relaxed);pending.reap(now+Duration::from_secs(120));assert!(LANE.acquire().is_some());
    }
}
