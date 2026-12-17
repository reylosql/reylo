select json_array(json_arrayagg(any_value(price)) over (), count(*)) as doc, json_object('prices', json_arrayagg(any_value(price)) over (), 'n', count(*)) as same from entries where false
