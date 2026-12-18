select json_array(select count(*) from items i group by i.bucket) as counts, json_array(select jsonb_agg_strict(i.note) from items i group by i.bucket) as notes
