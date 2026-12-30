insert into copies (id, big) select id, big from counts where big = :big and small between :low and :high
