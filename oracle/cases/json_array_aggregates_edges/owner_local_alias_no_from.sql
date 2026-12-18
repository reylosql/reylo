select (select jsonb_build_object('n', count(*), 'costs', json_arrayagg(json_array(select h.cost from holdings h))) from holdings x where x.id < 0) as doc
