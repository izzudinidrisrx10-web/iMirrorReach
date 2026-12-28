// Client-side only. Coordinates refer to the 387 x 908 iMirrorReach window
// used for calibration. Start with a stationary image and hidden pointer.
export function pointerController() {
  const width = 387, height = 908, top = 119, bottom = 895, margin = 10;
  // The iOS pointer is a translucent disk: shown = base + alpha*(grey-base).
  // Its contrast depends on what is under it, so match that prediction
  // rather than looking for a fixed amount of change.
  const grey = 56, alpha = 0.48, radius = 8.6;
  const rows = [];
  for (let dy=-8; dy<=8; dy++) rows.push([dy, Math.floor(Math.sqrt(radius**2-dy*dy))]);
  const inside = ([x,y]) => Number.isInteger(x) && Number.isInteger(y)
    && x >= 14 && x < width-14 && y >= 130 && y < 884;
  const unclear = message => Object.assign(Error(message), {unclear:true});

  function validate(f) {
      if (f.width !== width || f.height !== height || f.data.length !== width*height*4)
        throw Error('Mirror resized or invalid frame');
  }
  function locate(base, frame) {
    validate(base);
    validate(frame);
    // Row prefix sums keep the disk sums cheap at every position.
    const stride = width+1, match = new Float64Array(stride*height), energy = new Float64Array(stride*height);
    let strong = 0;
    for (let y=top; y<bottom; y++) for (let x=0; x<width; x++) {
      const i = (y*width+x)*4, o = y*stride+x;
      let m = 0, e = 0, delta = 0;
      for (let c=i; c<i+3; c++) {
        const expected = alpha*(grey-base.data[c]), seen = frame.data[c]-base.data[c];
        m += expected*(seen-expected/2);
        e += expected*expected;
        delta += Math.abs(seen);
      }
      if (delta >= 38 && ++strong > 1200) throw Error('Scene changed');
      match[o+1] = match[o]+m;
      energy[o+1] = energy[o]+e;
    }
    const score = new Float64Array(width*height).fill(-Infinity);
    let best = -Infinity, bx = 0, by = 0;
    for (let y=top+margin; y<bottom-margin; y++) for (let x=margin; x<width-margin; x++) {
      let sum = 0;
      for (const [dy,half] of rows) {
        const o = (y+dy)*stride+x;
        sum += match[o+half+1]-match[o-half];
      }
      score[y*width+x] = sum;
      if (sum > best) { best = sum; bx = x; by = y; }
    }
    let possible = 0;
    for (const [dy,half] of rows) {
      const o = (by+dy)*stride+bx;
      possible += (energy[o+half+1]-energy[o-half])/2;
    }
    // 1 is a perfect match. Too little is noise, too much is another object.
    const fit = best/(possible+1);
    if (best < 3500 || fit < 0.5 || fit > 1.6) throw unclear('Pointer unclear');
    // Never pick between two plausible positions.
    for (let y=top+margin; y<bottom-margin; y++) for (let x=margin; x<width-margin; x++)
      if ((Math.abs(x-bx) > 14 || Math.abs(y-by) > 14) && score[y*width+x] > best/2)
        throw unclear('Ambiguous movement');
    if (!inside([bx,by])) throw unclear('Pointer clipped');
    return [bx,by];
  }

  function correction([x,y], [tx,ty], gain=1) {
    const dx=tx-x, dy=ty-y, distance=Math.hypot(dx,dy);
    if (distance <= 6) return null;
    // Invert the observed iPhone 13 acceleration curve, using vector length.
    const counts = Math.min(75, Math.sqrt(distance / (0.048 * gain)));
    return [dx,dy].map(d=>Math.round(d*counts/distance));
  }

  // Pass a known pointer-free frame as base to aim again before the pointer fades.
  function observer(capture, {base, wait=ms=>new Promise(done=>setTimeout(done,ms))}={}) {
    const fixed = base;
    return async reset => {
      if (reset) {
        base = fixed ?? await capture();
        validate(base);
        return;
      }
      // Wireless video lags, so accept a position only when two frames agree.
      await wait(200);
      let previous, failure;
      for (let tries=0; tries<15; tries++) {
        try {
          const position = locate(base, await capture());
          if (previous && Math.hypot(position[0]-previous[0],position[1]-previous[1]) <= 1) return position;
          previous = position;
        } catch (error) {
          if (!error.unclear) throw error;
          failure = error;
          previous = undefined;
        }
        await wait(40);
      }
      throw failure ?? unclear('Pointer still moving');
    };
  }

  async function aim(target, observe, move) {
    if (!Array.isArray(target) || target.length !== 2 || !inside(target))
      throw Error('Target outside calibrated video');
    await observe(true);
    const history = [];
    // Small moves that reveal a pointer hidden by the background or an edge.
    const search = [[-25,18],[18,25],[-30,-30]];
    let delta=[12,-12], previous, gain=1;
    const start = Date.now();
    for (let step=0; step<9; step++) {
      if (Date.now()-start > 15000) throw Error('Aim expired');
      await move(...delta);
      let pos;
      try {
        pos = await observe(false);
      } catch (error) {
        if (!error.unclear || !search.length) throw error;
        // The distance of a hidden move is unknown, so restart the gain check.
        delta = search.shift();
        previous = undefined;
        gain = 1;
        continue;
      }
      if (!inside(pos)) throw Error('Invalid position');
      const distance = Math.hypot(pos[0]-target[0], pos[1]-target[1]);
      history.push({delta,pos,distance:Math.round(distance)});
      if (previous) {
        const dx=pos[0]-previous[0], dy=pos[1]-previous[1];
        const measured=Math.hypot(dx,dy), counts=Math.hypot(...delta);
        if (measured < 3 || dx*delta[0]+dy*delta[1] < 0.8*measured*counts
            || distance >= Math.hypot(previous[0]-target[0],previous[1]-target[1]))
          throw Error('No confirmed progress');
        gain=Math.max(0.65, Math.min(1.5, measured/(0.048*counts*counts)));
      }
      previous=pos;
      delta=correction(pos,target,gain);
      if (!delta) return history;
    }
    throw Error('Move limit reached');
  }
  return {locate, correction, observer, aim};
}
