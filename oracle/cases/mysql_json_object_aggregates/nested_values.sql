select json_objectagg(tag, json_object('label', note, 'price', cost, 'paid', ok, 'n', qty)) as by_tag from items
