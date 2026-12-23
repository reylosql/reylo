select doc -> 'e' -> 0 as e0, doc -> 'e' ->> -1 as elast, doc -> 'e' -> '0' as ekey, doc #>> '{e,0}' as epath, doc['e'][0] as esub, doc['e'][-1] as esublast from docs
