select if(id > 1, json_object('t', id = 1), json_object('t', id = 2, 'm', max(id))) as doc from entries group by id
