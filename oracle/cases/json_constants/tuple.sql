select jsonb_build_array('a', 1, id) as pair, jsonb_build_object('at', jsonb_build_array('b', jsonb_build_object('k', 'c'))) as nested from payment
