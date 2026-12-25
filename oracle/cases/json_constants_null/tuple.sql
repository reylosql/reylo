select jsonb_build_array(1, null) as pair, json_build_array(null, id) as list, jsonb_build_array(null) as lone, json_array(1, null null on null) as kept from payment
