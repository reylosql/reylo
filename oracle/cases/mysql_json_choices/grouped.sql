select tag, if(count(*) > 1, json_object('n', count(*)), json_object('id', any_value(id))) as doc from entries group by tag
