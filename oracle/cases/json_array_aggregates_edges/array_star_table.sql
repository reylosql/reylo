select array_to_json(array(select s.* from solo s order by s.v)) as vs
