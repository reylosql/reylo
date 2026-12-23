update docs set doc = doc where id = :id returning doc['deep'][-1][-1]['k'] as k, raw #> '{a,b,c}' as c, old.doc -> 'pair' -> -1 as old_p, new.doc['name'] -> 0 as new_name
