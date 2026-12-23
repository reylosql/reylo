select doc -> 'mix' -> 0 as m0, doc -> 'mix' -> -1 as mlast, doc #> '{mix,0}' as mpath, doc['mix']['-1'] as msub, doc -> 'mix' ->> 0 as mtext, doc -> 'mix' -> '0' as mkey from docs
