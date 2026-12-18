select a.id, (select json_objectagg(t.k : t.v) from (values ('cost', a.cost)) t(k, v)) as costs
from amounts a group by rollup(a.id, a.cost)
