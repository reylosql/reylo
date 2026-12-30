select id, lag(id) over (order by id) as before_id, lag(pulses) over (order by id) as before_pulses from meters
order by id
