select o.name, jsonb_build_object('t', o.name || json_array(select max(i.kind) from items i)::text, 'n', count(*)) as doc from owners o group by o.name
