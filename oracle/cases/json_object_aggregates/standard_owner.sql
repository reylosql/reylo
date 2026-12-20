select bucket, (select json_objectagg(i.tag : 1)) as tags,
       (select json_objectagg('cost' : i.cost)) as costs,
       (select json_objectagg(h.tag : h.cost) from holdings h) as holdings
from items i group by bucket
