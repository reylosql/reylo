select json_array('a', 1, id) as pair, json_object('at', json_array('b', json_object('k', 'c'))) as nested from payment
