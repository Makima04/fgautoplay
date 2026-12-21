use fgo_scene::{vision_ocr::*,ocr_screen::*};
fn main(){for path in std::env::args().skip(1){
let f=image::open(&path).unwrap().to_rgb8();
for (l,t,r,b) in [(480,100,1245,615),(270,77,1020,161),(450,89,844,153),(715,135,1020,220),(1090,145,1235,222),(0,0,1280,720)]{
for scale in [1,2,3]{let v=ocr_roi_logical(&f,l,t,r,b,scale);println!("{l},{t} x{scale} {:?}",v.iter().map(|b|b.text.as_str()).collect::<Vec<_>>()); if l==480 {println!("{:?}",scan_grand_duel_cards(&v));}}
}}}
