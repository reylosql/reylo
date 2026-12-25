-- A NULL the statement writes is null in the document, or left out of it.
select json_object('id': id, 'none': null) as kept, json_object('id': id, 'none': null absent on null) as left_out, json_array(1, null null on null) as pair, json_array(1, null) as one, json_array(null) as empty from posts
