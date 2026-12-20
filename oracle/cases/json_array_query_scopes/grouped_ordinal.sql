select o.name, jsonb_build_object('t', o.name || json_array(select json_arrayagg(1))::text, 'n', count(*)) as doc from owners o group by 1
