select id from bookings where room = :room and guest = :guest and (status = 'held' or status = 'paid')
