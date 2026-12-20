select a.id, (select json_objectagg(b.tag : b.cost) from amounts b where b.bucket = a.bucket) as costs
from amounts a
