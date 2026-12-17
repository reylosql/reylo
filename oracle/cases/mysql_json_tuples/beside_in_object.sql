select tag as k, json_object('top', max(id), 'rows', json_array(json_arrayagg(price))) as doc from entries group by k
