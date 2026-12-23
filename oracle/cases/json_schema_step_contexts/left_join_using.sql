select doc -> 'x' -> 0 as x, doc['x'][0] as y from jb left join ja using (doc)
