select json_object('names', json_arrayagg(any_value(name)) over (), 'all', json_arrayagg(name), 'n', count(*)) as doc from users where false
