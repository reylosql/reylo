select json_object('name', name, 'n', count(*), 'top', max(score), 'scores', json_arrayagg(score), 't', name = 'a', 'any', max(id) > 1) as doc from users group by name with rollup
