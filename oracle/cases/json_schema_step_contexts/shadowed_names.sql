with ja as (select id, doc from jb) select doc -> 'x' -> 0 as x, doc['x'][-1] as y, ja.doc #>> '{x,0}' as z from ja
