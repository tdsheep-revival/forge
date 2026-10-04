"""Conservative SVG analysis for the map size and refinement passes (stdlib only)."""
import copy
import math
import re
import xml.etree.ElementTree as ET

SVG_NS = 'http://www.w3.org/2000/svg'
ET.register_namespace('', SVG_NS)
NUMBER = r'[-+]?(?:\d*\.\d+|\d+\.?\d*)(?:[eE][-+]?\d+)?'


def matrix_product(a, b):
    return [a[0]*b[0]+a[2]*b[1], a[1]*b[0]+a[3]*b[1],
            a[0]*b[2]+a[2]*b[3], a[1]*b[2]+a[3]*b[3],
            a[0]*b[4]+a[2]*b[5]+a[4], a[1]*b[4]+a[3]*b[5]+a[5]]


def maximum_scale(a):
    x=a[0]**2+a[1]**2; y=a[2]**2+a[3]**2; z=a[0]*a[2]+a[1]*a[3]
    return math.sqrt(max(0, (x+y+math.sqrt((x-y)**2+4*z*z))/2))


def usage(manifest):
    matrices={}; layers={}; animated={}; filtered={}; result={}
    for node in manifest['nodes']:
        parent=node['parent']; matrix=matrix_product(matrices.get(parent,[1,0,0,1,0,0]),node['matrix'])
        matrices[node['id']]=matrix; layers[node['id']]=layers.get(parent,node['id'])
        animated[node['id']]=animated.get(parent,False) or 'frame_variant' in node
        filtered[node['id']]=filtered.get(parent,False) or 'color_filter' in node
        if 'asset' in node:
            record=result.setdefault(node['asset'],{'scale':0,'layers':set(),'nodes':[],'animated':False,'filtered':False})
            record['filtered'] |= filtered[node['id']]
            record['animated'] |= animated[node['id']]
            record['scale']=max(record['scale'],maximum_scale(matrix))
            record['layers'].add(layers[node['id']]); record['nodes'].append(node['id'])
    return result


def transform(text):
    result=[1,0,0,1,0,0]
    for operation, body in re.findall(r'(\w+)\(([^)]+)\)', text):
        values=[float(v) for v in re.findall(NUMBER,body)]
        if operation=='matrix' and len(values)==6: child=values
        elif operation=='translate' and len(values) in (1,2): child=[1,0,0,1,values[0],values[1] if len(values)>1 else 0]
        else: raise ValueError('Unsupported SVG transform')
        result=matrix_product(result,child)
    return result


def polygon(path):
    """Single closed contour with M/L/Q only; do not invent hole topology."""
    tokens=re.findall(r'[A-Za-z]|'+NUMBER,path); points=[]; i=0; closed=False
    while i<len(tokens):
        command=tokens[i]; i+=1
        if command in ('M','L'):
            if command=='M' and points: return None
            if i+2>len(tokens): return None
            try: point=(float(tokens[i]),float(tokens[i+1]))
            except ValueError: return None
            i+=2; points.append(point)
        elif command=='Q':
            if not points or i+4>len(tokens): return None
            try: cx,cy,x,y=map(float,tokens[i:i+4])
            except ValueError: return None
            i+=4; x0,y0=points[-1]
            # Quadratic deviation bound: <= 0.08 Flash pixels per segment.
            curvature=math.hypot(x0-2*cx+x,y0-2*cy+y)
            count=max(1,math.ceil(math.sqrt(curvature/(8*.08))))
            if count>512: return None
            for step in range(1,count+1):
                t=step/count; u=1-t
                points.append((u*u*x0+2*u*t*cx+t*t*x,u*u*y0+2*u*t*cy+t*t*y))
        elif command=='Z': closed=True
        else: return None
    if not closed or len(points)<3: return None
    points=[point for i,point in enumerate(points) if i==0 or point!=points[i-1]]
    if points[-1]==points[0]: points.pop()
    if len(points)<3 or len(points)>1024: return None
    # Reject self intersections; native triangulation accepts simple polygons.
    def cross(a,b,c): return (b[0]-a[0])*(c[1]-a[1])-(b[1]-a[1])*(c[0]-a[0])
    edges=list(zip(points,points[1:]+points[:1]))
    for index,(a,b) in enumerate(edges):
        for j in range(index+2,len(edges)):
            if index==0 and j==len(edges)-1: continue
            c,d=edges[j]
            if cross(a,b,c)*cross(a,b,d)<-1e-8 and cross(c,d,a)*cross(c,d,b)<-1e-8: return None
    return points


def flatten_svg(svg):
    root=ET.fromstring(svg); paths=[]; definitions=[]
    def visit(element,matrix=None,opacity=1):
        if matrix is None: matrix=[1,0,0,1,0,0]
        tag=element.tag.rsplit('}',1)[-1]
        if tag=='defs': definitions.extend(copy.deepcopy(list(element))); return
        if any(key in element.attrib for key in ('filter','clip-path','mask','style')): raise ValueError('Effect SVG stays rasterized')
        matrix=matrix_product(matrix,transform(element.get('transform','')))
        opacity*=float(element.get('opacity','1'))
        if tag in ('svg','g'):
            if tag=='g' and float(element.get('opacity','1')) != 1:
                raise ValueError('Group opacity needs compositing, not separate polygons')
            for child in element: visit(child,matrix,opacity)
        elif tag=='path':
            leaf=copy.deepcopy(element); leaf.attrib.pop('transform',None); leaf.attrib.pop('opacity',None)
            leaf.set('transform','matrix('+ ' '.join(map(str,matrix))+')')
            if opacity!=1: leaf.set('opacity',str(opacity))
            paths.append((leaf,matrix,opacity))
        else: raise ValueError('Unsupported SVG drawing primitive')
    visit(root)
    return root,paths,definitions


def svg_parts(svg):
    """Ordered geometry runs and raster detail runs, preserving paint order."""
    try: root,paths,definitions=flatten_svg(svg)
    except (ValueError,ET.ParseError): return None
    viewbox=list(map(float,root.get('viewBox').split())); area=viewbox[2]*viewbox[3]
    parts=[]; raster=[]; geometries=0
    def flush():
        if not raster: return
        child=ET.Element(root.tag,root.attrib)
        if definitions:
            defs=ET.SubElement(child,'{'+SVG_NS+'}defs');defs.extend(copy.deepcopy(definitions))
        child.extend(copy.deepcopy(raster));raster.clear();parts.append({'svg':ET.tostring(child,encoding='unicode')})
    for leaf,matrix,opacity in paths:
        fill=leaf.get('fill',''); points=None
        if re.fullmatch('#[0-9a-fA-F]{6}',fill) and leaf.get('stroke','none')=='none' and len(re.findall('[MLQZ]',leaf.get('d','')))<=48:
            points=polygon(leaf.get('d',''))
        if points:
            points=[(matrix[0]*x+matrix[2]*y+matrix[4],matrix[1]*x+matrix[3]*y+matrix[5]) for x,y in points]
            filled=abs(sum(x0*y1-x1*y0 for (x0,y0),(x1,y1) in zip(points,points[1:]+points[:1])))/2
            if filled<max(5000,area*.04): points=None
        if points:
            flush(); alpha=float(leaf.get('fill-opacity','1'))*opacity
            parts.append({'points':[(x-viewbox[0],y-viewbox[1]) for x,y in points], 'color':[int(fill[i:i+2],16)/255 for i in (1,3,5)]+[alpha]});geometries+=1
        else: raster.append(leaf)
    flush()
    # Limit extra draw calls to a few meaningful broad regions.
    return parts if geometries and len(parts)<=12 else None


def solid_color(svg):
    try: _,paths,_=flatten_svg(svg)
    except (ValueError,ET.ParseError): return None
    if not paths: return None
    colors=[]
    for leaf,_,opacity in paths:
        fill=leaf.get('fill','')
        if leaf.get('stroke','none')!='none' or not re.fullmatch('#[0-9a-fA-F]{6}',fill): return None
        colors.append(tuple(int(fill[i:i+2],16)/255 for i in (1,3,5)))
    # Coverage already includes opacity/overlaps; a single RGB remains sufficient.
    return list(colors[0])+[1.] if len(set(colors))==1 else None


def density(svg,scale,max_zoom=2):
    """Small placement + broad detail budget; keep sharp/gradient art denser."""
    try: _,paths,_=flatten_svg(svg)
    except (ValueError,ET.ParseError): return min(1.,max(.5,scale*max_zoom/2))
    commands=sum(len(re.findall('[MLQCZ]',p.get('d',''))) for p,_,_ in paths)
    strokes=any(p.get('stroke','none')!='none' for p,_,_ in paths)
    gradients=any(p.get('fill','').startswith('url(') for p,_,_ in paths)
    broad=commands<100 and len(paths)<=12 and not strokes and not gradients
    # Relative to current 2x raster. Broad regions use fewer texels than detail.
    required=(.5 if broad else 1.)*scale*max_zoom/2
    for level in (.125,.25,.5,.75,1.):
        if level>=required-1e-6: return level
    return 1.
