select json_objectagg(tag : cost) as costs, isnull(json_objectagg(tag : qty), '{}') as quantities
from amounts where id < 0
