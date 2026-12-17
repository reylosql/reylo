select array_to_json(array(select s.* from solo_array s where cardinality(s.v) = 1)) as vs
