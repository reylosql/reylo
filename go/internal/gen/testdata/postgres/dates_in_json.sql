select json_build_object('d', date '2026-12-09', 'ts', timestamp '2026-12-09 06:05:12.5', 'tz', timestamptz '2026-12-09 06:05:12.5+00',
                         'old', timestamptz '1850-06-01 00:00:00+00', 'bc', timestamptz '0044-03-15 12:00:00+00 BC', 'far', timestamptz '12026-01-01 00:00:00+00') as doc
