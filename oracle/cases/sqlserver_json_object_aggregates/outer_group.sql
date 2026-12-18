select a.id, (select json_objectagg('cost' : a.cost)) as costs
from amounts a group by a.id
