select json_build_object('kind', 'card', 'at', json_build_array('b', 1)) as doc, json_object('k': 'v', 'n': 2) as standard, json_array('a', id) as list from payment
