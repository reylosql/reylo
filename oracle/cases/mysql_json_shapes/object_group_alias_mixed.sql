select name as k, json_object('n', count(*), 'twice', concat(name, count(*))) as o, json_object('name', name) as doc from users group by k
