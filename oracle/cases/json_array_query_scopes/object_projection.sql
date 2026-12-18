select o.id, (select jsonb_build_object('xs', json_arrayagg(o.id), 'x', jsonb_object_agg(v)) from (values (1)) v(jsonb_object_agg) where false) as doc from owners o group by o.id
