select array_to_json(array(select f.* from rows_of_one() f)) as vs
