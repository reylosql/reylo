select a.id, (select json_objectagg(b.k : b.v) from (values (a.tag, a.cost)) b(k, v)) as costs,
       (select json_objectagg(a.tag : a.cost) from amounts a) as all_costs
from amounts a
