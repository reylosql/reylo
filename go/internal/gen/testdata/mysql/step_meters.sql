select id, lag(id) over (order by id) as before_id, lag(pulses) over (order by id) as before_pulses from meters
where id >= :least
order by id
