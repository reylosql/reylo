select t -> 'tup' -> -1 as tup_last, t #>> '{tup,0}' as tup_first, t['tup'][2] as tup_third, t -> 'pre' -> 0 as pre_first, t['pre'][-1] as pre_last from d7
