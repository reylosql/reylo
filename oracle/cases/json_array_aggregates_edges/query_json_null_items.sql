select json_array(select d.body from docs d order by d.id) as bodies, json_array(select d.raw from docs d order by d.id returning jsonb) as raws
