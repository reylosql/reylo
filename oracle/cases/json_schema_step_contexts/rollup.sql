select doc -> 'name' -> 0 as n, doc['deep'][0][0]['k'] as k, raw #> '{a,b,c}' as c from docs group by rollup (doc), id
