select doc -> 'x' ->> 0 as x, doc #> '{x,-1}' as y from ja natural full join jb
