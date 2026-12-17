update solo set v = v + 1 returning jsonb_build_object('before', (select old.*), 'after', (select new.*)) as doc
