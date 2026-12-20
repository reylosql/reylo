select i.bucket, pg_catalog.jsonb_agg_strict(i.qty) as qs, pg_catalog.json_agg_strict(i.note order by i.id) as notes from items i group by i.bucket
