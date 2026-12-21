use fgo_scene::*;
use fgo_device::AdbDevice;
use fgo_detect::Detect;
use std::{env,thread,time::Duration,path::Path};
fn main() {
 let root=Path::new(env!("CARGO_MANIFEST_DIR")).join("../../..").canonicalize().unwrap();
 let out=env::var("T").unwrap();
 let farm=env::var("FARM").is_ok();
 let mut device=AdbDevice::new("127.0.0.1:5555",Some(&root));
 device.connect().unwrap();
 let mut sup=SupportConfig::load(&root.join("config/support.json")).with_farm_override("幼体／提亚马特");
 sup.class_filter="archer".into();
 sup.servant_names=vec!["幼体／提亚马特".into(),"提亚马特".into()];
 sup.fallback="stop".into();
 let cfg=SceneConfig{
  nav_mode: if farm {QuestNavMode::FreeFarm} else {QuestNavMode::GrandDuel},
  farm_support_servant:"幼体／提亚马特".into(),
  farm_quest_keyword:"冠位钻研战 VII".into(),
  farm_max_runs:2, repeat_quest:farm,
  battle_script:"abcdefghik3465".into(),
  auto_master_skill:true,auto_switch_mystic_code:false,
  peek_cards_before_skills:false,bench_numeric_ocr:false,
  apple_policy:ApplePolicy::Gold,refill_limit:Some(env::var("LIMIT").unwrap_or("0".into()).parse().unwrap()),
  ..Default::default()
 };
 let mut runner=SceneRunner::new(Detect::from_dir(&root.join("assets/cn")),cfg,sup).with_static_quests_dir(&root.join("data/quests/grand")).with_ce_templates_dir(&root.join("assets/cn/ce"));
 for _ in 0..1600 {
  if Path::new(&out).join("stop").exists(){break}
  let (t,im)=runner.tick(&mut device);
  if t.act!="wait" || t.streak<2 || t.n%20==0 || t.stop.is_some(){
    println!("{} {:?} {} {:?} t={} done={} ap={} {:?} {}",t.n,t.screen,t.act,t.tap,t.battle_turn,t.quests_completed,runner.apples_used(),t.stop,t.detail);
    if let Some(f)=im { f.save(format!("{out}/tick-{}.png",t.n)).unwrap(); }
  }
  if t.stop.is_some() || (t.act=="unknown_close_miss" && t.streak>20) || env::var("UNTIL").is_ok_and(|a|a==t.act) {break}
  thread::sleep(Duration::from_millis(120));
 }
}
