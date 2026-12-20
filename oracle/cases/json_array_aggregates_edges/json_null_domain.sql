select json_arrayagg(d.body order by d.id) as bodies, jsonb_agg_strict(jsonb_build_object('b', d.body)) as objects from docs d
