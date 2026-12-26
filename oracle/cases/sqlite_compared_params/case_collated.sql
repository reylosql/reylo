select id from payments where case when note = 'x' collate nocase then status else was end = :s
