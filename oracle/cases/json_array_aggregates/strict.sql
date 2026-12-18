select i.bucket, json_agg_strict(i.qty order by i.id) as quantities, jsonb_agg_strict(i.note) as notes from items i group by i.bucket
