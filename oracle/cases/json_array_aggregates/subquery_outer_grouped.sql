select (select jsonb_build_object('t', h.tag, 'names', json_arrayagg(o.name)) from holdings h group by h.tag order by h.tag limit 1) as doc from owners o
