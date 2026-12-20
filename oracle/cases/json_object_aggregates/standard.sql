select bucket, json_objectagg(tag : cost) as totals, json_objectagg(tag value qty null on null returning jsonb) as quantities,
       json_objectagg(tag : qty absent on null with unique keys) as present
from items group by bucket
