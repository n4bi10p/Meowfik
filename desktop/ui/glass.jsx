import React from "react";
import {createRoot} from "react-dom/client";
import {Glass, SegmentedControl} from "glisse";

const palettes = [
  ["mono", "Monochrome", "#fff", "#444"],
  ["ocean", "Ocean", "#74daff", "#3542ea"],
  ["dusk", "Dusk", "#ff8bbd", "#884bff"],
  ["ember", "Ember", "#ffe5ad", "#b85529"],
  ["solid", "Solid", "#42434a", "#42434a"],
];
const items = palettes.map(([value, name, a, b]) => ({
  value, label: <span className="sample" title={name} aria-label={name}
    style={{background: `linear-gradient(145deg,${a},${b})`}} />
}));

// Render a static image so Glisse can sample the backdrop without reading
// a live canvas on every frame. Only palette changes need a fresh drawing.
function drawSky(name) {
  const css = getComputedStyle(document.documentElement);
  const [sky, light, reflection] = ["--sky","--light","--reflection"].map(key => css.getPropertyValue(key).trim());
  const canvas = document.createElement("canvas");
  canvas.width = 1440;
  canvas.height = 960;
  const ctx = canvas.getContext("2d");
  ctx.fillStyle = sky;
  ctx.fillRect(0,0,1440,960);

  function bloom(x,y,rx,ry,color,power,angle=0) {
    ctx.save();
    ctx.translate(x,y);
    ctx.rotate(angle);
    ctx.scale(rx,ry);
    const glow = ctx.createRadialGradient(0,0,0,0,0,1);
    glow.addColorStop(0,color);
    glow.addColorStop(.35,color+"72");
    glow.addColorStop(1,color+"00");
    ctx.globalAlpha=power;
    ctx.fillStyle=glow;
    ctx.fillRect(-1,-1,2,2);
    ctx.restore();
  }
  const mono = name === "mono";
  let seed=27;
  function random() { seed=seed*16807%2147483647; return seed/2147483647; }
  if (name === "ember") {
    // Warm window light over layers of distant ridgelines.
    bloom(410,80,640,580,reflection,.5);
    bloom(470,380,135,680,reflection,.16,.43);
    bloom(1140,670,720,300,light,.45);
    bloom(540,550,790,115,light,.24,-.08);
    for (let trail=0;trail<5;trail++) {
      ctx.beginPath();
      ctx.moveTo(0,960);
      let y=0;
      for (let x=0;x<=1440;x+=3) {
        y=.96*y+7*(random()-.5);
        const valley=175*Math.sin(Math.PI*x/1440);
        ctx.lineTo(x,500+trail*56+valley+50*Math.sin(x/106+2*trail)+y);
      }
      ctx.lineTo(1440,960);
      ctx.fillStyle="#110a06";
      ctx.globalAlpha=.23+.09*trail;
      ctx.fill();
    }
    return canvas.toDataURL();
  }

  if (name === "dusk") {
    bloom(780,310,85,675,reflection,.39,.87);
    bloom(1010,220,150,740,light,.49,.87);
  } else if (name === "ocean") {
    bloom(1200,980,920,310,light,.9);
    bloom(1080,980,410,220,reflection,.75);
  }
  bloom(710,310,480,550,light,mono ? .13 : .32);
  if (mono) {
    bloom(721,256,124,467,light,.22);
    bloom(720,278,34,315,reflection,.22);
  }
  bloom(35,590,530,480,reflection,mono ? .08 : .38);
  bloom(1390,750,630,390,light,mono ? .09 : .58);
  bloom(960,655,540,94,reflection,mono ? .1 : .32,.23);
  bloom(410,520,610,65,light,.15,-.17);
  bloom(525,520,315,47,reflection,mono ? .24 : .32,-.22);
  bloom(855,553,360,38,light,mono ? .18 : .44,.3);

  // Fine crossing strands give the rim a small, high-frequency detail to bend.
  for(let i=0;i<86;i++) {
    const t=i/85;
    ctx.beginPath();
    ctx.moveTo(-30,420+410*t);
    ctx.bezierCurveTo(465,740-540*t,850,310+700*t,1470,650-175*t);
    ctx.lineWidth=.85;
    ctx.strokeStyle=i%3 ? reflection : light;
    ctx.globalAlpha=(.015+.055*Math.pow(Math.sin(t*Math.PI*2),4))*(mono ? .62 : 1);
    ctx.stroke();
  }
  for(let i=0;i<400;i++) {
    ctx.globalAlpha=random()*.35;
    ctx.fillStyle="#ffffff";
    const r=random()*1.7+.3;
    ctx.fillRect(random()*1440,random()*960,r,r);
  }
  return canvas.toDataURL();
}

const skies = new Map();
const lens = createRoot(document.getElementById("lens"));
const picker = createRoot(document.getElementById("themes"));
window.paintTheme = (name, onValueChange) => {
  const solid = name === "solid";
  const image = document.getElementById("silk");
  if (!solid) {
    if (!skies.has(name)) skies.set(name,drawSky(name));
    image.src=skies.get(name);
  }
  lens.render(solid ? null : <Glass className="lensSurface" />);
  picker.render(
    <SegmentedControl aria-label="Color theme" size="lg" items={items}
      style={{"--lg-tab-width":"min(54px, 15vw)"}} value={name} onValueChange={onValueChange} />
  );
  document.getElementById("themeName").textContent = palettes.find(p => p[0] === name)[1];
};
