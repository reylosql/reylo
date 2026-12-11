select (select json_build_object('q', row_to_json(q)) from other e limit 1) as j from docs p left join other q on q.a = p.d
