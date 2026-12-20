select name as k, json_object('name', name, 'n', count(*), 'top', max(score), 'ids', json_arrayagg(id), 't', name = 'a') as doc from users group by k
