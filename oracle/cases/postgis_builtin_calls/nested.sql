select pg_try_advisory_xact_lock(length(name)) as by_length, abs(length(name)) as size,
  md5(md5(name)) as twice, upper(lower(name)) as folded, upper(btrim(replace(name, 'a', 'b'))) as cleaned,
  round(abs(size) / 2.0, 1) as half, abs(length(note)) as maybe, length(shape::text) as drawn
from jobs
