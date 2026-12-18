select (select json_objectagg('cost':cost)) as costs
from amounts where id = 1
