select i.bucket, json_arrayagg(i.cost) filter (where i.qty > 2) as costs, jsonb_agg_strict(i.note) filter (where false) as none from items i group by i.bucket
