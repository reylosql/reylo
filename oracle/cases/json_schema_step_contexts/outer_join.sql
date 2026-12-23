select d2.doc -> 'pair' -> -1 as p, d2.doc['deep'][-1][-1] as q, d2.raw #> '{a,b,c}' as c from docs d1 left join docs d2 on d2.id = d1.id + 3
