select json_object('n', count(*)) as o, json_object('name', name, 't', name = 'a') as doc from users group by name with rollup
