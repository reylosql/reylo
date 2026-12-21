select hashtext(name) as h, hashtextextended(name, 0) as h8, hashtext(note) as maybe,
  pg_try_advisory_xact_lock(hashtextextended(name, 0)) as locked,
  pg_try_advisory_xact_lock(hashtext(name)) as locked_int4
from jobs
