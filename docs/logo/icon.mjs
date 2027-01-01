// The Gigaraft app icon ("Akış"). Small sizes sit on whole pixels; from 64 up one drawing is scaled.
import { writeFileSync } from 'node:fs';
const P='#0B3C49',E='#2F7082',C='#F4EFE3',O='#FF7A3D',S=7/12;
// size: [left edge, side plank, gap, middle plank, top, plank height, rope top, rope height]
const fit={16:[2,3,1,4,2,8,4.5,3],20:[3,4,1,4,3,10,6,3.5],24:[3,5,1,6,3.5,11.5,7.5,4.5],30:[4,6,2,6,4.5,14.5,9.5,5],32:[4,6,2,8,4.5,15.5,10,5.5],36:[5,7,2,8,5.5,17,11,6],40:[5,8,2,10,6,19,12.5,6.5],48:[6,10,3,10,7.5,22.5,14.5,8]};
const poly=(pts,f)=>`<path d="M${pts.map(p=>p.map(n=>+n.toFixed(3)).join(' ')).join('L')}Z" fill="${f}"/>`;
export function mark(s,[x,w,g,m,t,h,rt,rh],planks,rope,out){
  const c=s/2,y=X=>(X<c?X-x:s-x-X)*S, a=x+w, b=x+w+g, d=s-b, e=s-a, R=s-x;
  return poly([[x,t],[a,t+y(a)],[a,t+h+y(a)],[x,t+h]],planks)+poly([[b,t+y(b)],[c,t+y(c)],[d,t+y(d)],[d,t+h+y(d)],[c,t+h+y(c)],[b,t+h+y(b)]],planks)+poly([[e,t+y(e)],[R,t],[R,t+h],[e,t+h+y(e)]],planks)
   +poly([[x-out,rt-out*S],[c,rt+y(c)],[R+out,rt-out*S],[R+out,rt+rh-out*S],[c,rt+rh+y(c)],[x-out,rt+rh-out*S]],rope)}
export function icon(px){const k=fit[px]?px:48,f=fit[k],b=px<32?1/1:(px<64?k/40:k/64); // edge line
  return `<svg xmlns="http://www.w3.org/2000/svg" width="${px}" height="${px}" viewBox="0 0 ${k} ${k}"><rect x="${b/2}" y="${b/2}" width="${k-b}" height="${k-b}" rx="${k*.22-b/2}" fill="${P}" stroke="${E}" stroke-width="${b}"/>${mark(k,f,C,O,k<32?.5:1)}</svg>`}
export const sizes=[16,20,24,30,32,36,40,48,60,64,72,80,96,128,256];
let x=0;const at=[];let h='<body style="margin:0">';for(const s of sizes){at.push(`${s},${x}`);h+=`<div style="position:absolute;left:${x}px;top:0;line-height:0">${icon(s)}</div>`;x+=s+4}
writeFileSync('icon.html',h);writeFileSync('icon/at.txt',at.join('\n'));writeFileSync('icon/gigaraft.svg',icon(256));
let z='<body style="margin:16px;background:#fff">';for(const bg of['#f3f3f3','#202020'])z+=`<div style="background:${bg};padding:16px;display:flex;gap:18px;align-items:end">${[16,20,24,32,48].map(s=>`<div style="line-height:0">${icon(s)}</div><img src="data:image/svg+xml,${encodeURIComponent(icon(s))}" width="${s}" style="display:none">`).join('')}${icon(128)}${icon(256)}</div>`;writeFileSync('iconprev.html',z);
