select id from bookings where status in ('paid', 'held') and room = :room and guest = :guest
