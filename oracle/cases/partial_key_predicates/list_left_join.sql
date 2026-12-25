select v.id, r.id as booking from rooms v left join bookings r on r.room = v.id and r.guest = :guest and r.status = 'held' where v.id = :id
