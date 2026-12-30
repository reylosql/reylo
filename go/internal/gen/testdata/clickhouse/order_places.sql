select id, spot, extra, either, [spot] as spots, [(1, 'a'), (2, 'b')]::Array(Tuple(UInt8, String)) as pairs, [[(1, 2), (3, 4)]]::Polygon as area, [(1, 2), (3, 4)]::Ring as edge, [(1, 2)]::LineString as line, [[[(1, 2)]]]::MultiPolygon as areas
from orders
order by id
