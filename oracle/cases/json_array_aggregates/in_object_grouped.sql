select i.bucket, jsonb_build_object('notes', jsonb_agg_strict(i.note), 'costs', json_arrayagg(i.cost null on null)) as summary from items i group by i.bucket
