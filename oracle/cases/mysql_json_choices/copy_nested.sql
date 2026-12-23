select json_object('d', json_object('t', any_value(tag)), 'k', json_object('c', 1), 'r', rand() >= 0, 'n', count(*)) as doc, json_array(json_array(any_value(id)), count(*)) as list from entries
