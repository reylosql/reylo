-- Each time has as many fraction digits as the server says of the expression, whatever it is made of.
select at, greatest(at_ms, at) as later, least(at_us, at_ms) as earlier, coalesce(at_ms, at) as kept, if(id = 1, at, at_us) as chosen, case when id = 1 then at_ms else at end as branch,
  max(at_ms) over () as latest, timestamp('2026-10-20 10:00:00.5') as written, timestamp(name) as parsed, cast(at_us as datetime(2)) as coarse, addtime(at, span_ms) as moved, at + interval 1 microsecond as nudged,
  str_to_date('10:00:00.25', '%H:%i:%s.%f') as clock, sec_to_time(1.5) as seconds, sec_to_time(huge) as many_seconds, maketime(1, 2, 3.25) as made, time(at_us) as part, timediff(at_us, at) as gap, from_unixtime(1.125) as epoch, coalesce(stamp, at_us) as stamped,
  json_object('later', greatest(at_ms, at), 'written', timestamp('2026-10-20 10:00:00.5'), 'gap', timediff(at_us, at)) as doc
from sized
