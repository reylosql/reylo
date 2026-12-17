select array_to_json(array(select f.* from domain_of_one() f)) as vs
