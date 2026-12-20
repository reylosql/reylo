select id, json_objectagg(tag : cost) over (partition by bucket) as totals,
       json_objectagg(id : note) filter (where note is not null) over () as notes,
       json_objectagg(tag : cost) over (rows between 1 following and 1 following) as next
from items
