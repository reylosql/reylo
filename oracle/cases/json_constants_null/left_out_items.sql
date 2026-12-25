select json_array(1, null) as one, json_array(null) as none, json_array(null, id, amount) as some, json_array(null, id, null) as id from payment
