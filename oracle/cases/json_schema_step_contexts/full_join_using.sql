select doc -> 'x' -> 0 as x, doc['x'][0] as y from ja full join jb using (doc)
