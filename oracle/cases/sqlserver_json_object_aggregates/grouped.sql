select bucket, json_objectagg(tag : cost) as costs,
       json_objectagg(tag : qty null on null) as quantities,
       json_objectagg(tag : qty absent on null) as present
from amounts group by bucket
