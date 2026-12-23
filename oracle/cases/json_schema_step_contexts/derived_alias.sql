select ja.doc['x'][0] as x, doc -> 'x' -> -1 as y from (select doc from jb) ja
