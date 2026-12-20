select jsonb_build_object('rows', json_arrayagg(jsonb_build_object('cost', i.cost, 'name', i.tag)), 'n', count(*)) as summary from items i
