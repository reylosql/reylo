select v.id, r.id as booking from rooms v left join bookings r on r.room = v.id and r.guest = :guest where v.id = :id and (r.status = 'held' or r.id is null)
