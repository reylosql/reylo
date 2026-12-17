select array_to_json(array(select j.* from (solo s join solo_names n using (v)) as j)) as vs, array_to_json(array(select u.* from solo s join solo_names n using (v) as u)) as us
