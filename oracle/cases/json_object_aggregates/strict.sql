select bucket, json_object_agg_strict(tag, qty) as present,
       jsonb_object_agg_unique(tag, note) as notes, json_object_agg_unique_strict(tag, note) as named,
       jsonb_object_agg_strict(tag, doc) as docs, json_object_agg_unique(tag, cost) as costs,
       jsonb_object_agg_unique_strict(tag, cost) filter (where ok) as paid
from items group by bucket
