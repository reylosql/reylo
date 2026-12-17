select json_object('label', tag, 'pair', json_array(id, price)) as doc from entries
