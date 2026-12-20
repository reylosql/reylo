select json_array(select jsonb_build_object('id', i.id, 'qty', i.qty, 'doc', i.doc) from items i order by i.id) as rows
