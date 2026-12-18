select json_arrayagg(jsonb_build_object('tag', i.tag, 'cost', i.cost, 'note', i.note, 'qty', i.qty) order by i.id) as rows from items i
