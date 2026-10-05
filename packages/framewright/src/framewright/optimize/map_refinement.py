"""Image-space quality gates and deterministic small-texture packing."""
import math


def coverage_plane(image):
    # Godot serializes FORMAT_R8 PNG dumps as RGB(red, 0, 0), not luminance.
    return image.convert('RGB').getchannel('R')


class ImageErrorReference:
    """Prepare reference coverage and composites once for repeated quality trials."""

    def __init__(self, reference):
        import numpy as np
        a=np.asarray(reference.convert('RGBA'),dtype=np.float32)/255
        self.alpha=a[:,:,3].copy()
        self.black=a[:,:,:3]*a[:,:,3,None]
        # Keep the original float32 operation order. Subtracting two completed
        # white composites would round differently near the quality thresholds.
        self.white=self.black+1-self.alpha[:,:,None]

    @property
    def nbytes(self):
        return self.alpha.nbytes+self.black.nbytes+self.white.nbytes

    def compare(self, candidate):
        """Return the same metrics as a single image_error comparison."""
        import numpy as np
        b=np.asarray(candidate.convert('RGBA'),dtype=np.float32)/255
        if self.black.shape!=b[:,:,:3].shape:raise ValueError('Quality comparison dimensions differ')
        premultiplied=b[:,:,:3]*b[:,:,3,None]
        alpha=np.abs(self.alpha-b[:,:,3])*255
        black=np.abs(self.black-premultiplied)*255
        white=np.abs(self.white-premultiplied-1+b[:,:,3,None])*255
        return _error_metrics(alpha,black,white)


def image_error(reference, candidate):
    """Compare coverage and composites over black/white, including local errors."""
    return ImageErrorReference(reference).compare(candidate)


def _error_metrics(alpha, black, white):
    import numpy as np
    error=np.maximum(black,white)
    # Bound local degradation as well as global averages. Large flat regions
    # must not hide damage to a small detailed corner or a transparent edge.
    h,w=error.shape[:2];pad=np.pad(error,((0,(-h)%32),(0,(-w)%32),(0,0)),mode='edge')
    blocks=pad.reshape(math.ceil(h/32),32,math.ceil(w/32),32,3)
    local=np.sqrt(np.mean(blocks**2,axis=(1,3,4)))
    return {'rmse':float(np.sqrt(np.mean(error**2))), 'p99':float(np.percentile(error,99)),
            'local_rmse':float(local.max()),'alpha_rmse':float(np.sqrt(np.mean(alpha**2))),
            'alpha_max':float(alpha.max())}


def acceptable(error, compression=False):
    return error['rmse']<=1.25 and error['p99']<=5 and error['local_rmse']<=3 and error['alpha_rmse']<=0.6 and (not compression or error['alpha_max']<=2)


def scaled_candidate(image, factor):
    from PIL import Image
    # Pillow's RGBA resampling uses premultiplied coverage, avoiding fringes.
    size=(max(1,round(image.width*factor)),max(1,round(image.height*factor)))
    return image.resize(size,Image.Resampling.LANCZOS)


def shelf_pages(items, limit=1024, border=2):
    """Try several widths; preserve compact NPOT pages and a bounded texture size."""
    def layout(width):
        pages=[];positions=[];x=y=row=used=0
        for key,w,h in sorted(items,key=lambda item:(-item[2],-item[1],item[0])):
            w+=border*2;h+=border*2
            if w>width or h>limit:return None
            if x+w>width:y+=row;x=0;row=0
            if y+h>limit:
                pages.append((used,y+row,positions));positions=[];x=y=row=used=0
            positions.append((key,x+border,y+border));x+=w;row=max(row,h);used=max(used,x)
        if positions:pages.append((used,y+row,positions))
        return pages
    trials=[pages for width in (256,384,512,768,1024,1536,2048) if width<=limit and (pages:=layout(width))]
    return min(trials,key=lambda pages:(sum(w*h for w,h,_ in pages),len(pages))) if trials else []
