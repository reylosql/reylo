select json_object('name', name, 'score', score) as o, json_object('n', count(*), 'r', sum(count(*)) over w) as c from users where id = 999 window w as ()
