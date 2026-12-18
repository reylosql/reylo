with c as (select i.bucket, jsonb_agg_strict(i.qty) as quantities from items i group by i.bucket) select c.bucket, c.quantities from c
