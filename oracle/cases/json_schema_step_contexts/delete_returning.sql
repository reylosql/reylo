delete from docs where id = :id returning doc #>> '{deep,0,0,k}' as k, new.doc -> 'name' -> 0 as gone, old.doc['pair'][-1] as p
