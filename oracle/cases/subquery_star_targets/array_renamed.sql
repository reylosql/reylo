select array_to_json(array(select s.* from solo s (w))) as vs
