select json_build_object('arc', ST_CurveToLine(arc), 'solid', ST_AsText(solid)) as doc
from curves
