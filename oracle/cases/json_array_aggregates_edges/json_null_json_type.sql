select json_arrayagg(d.raw order by d.id) as raws, json_array(select d2.raw from docs d2 order by d2.id) as query_raws from docs d
