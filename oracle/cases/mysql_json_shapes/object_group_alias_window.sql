select name as k, json_object('name', name, 'all', json_arrayagg(sum(score)) over ()) as d from users group by k
