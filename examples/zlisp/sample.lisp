; zlisp sample program: recursion, lists, closures, let.

(define (fact n)
  (if (<= n 1)
      1
      (* n (fact (- n 1)))))

(define (fib n)
  (if (< n 2)
      n
      (+ (fib (- n 1)) (fib (- n 2)))))

(define (map f xs)
  (if (null? xs)
      '()
      (cons (f (car xs)) (map f (cdr xs)))))

(define (filter p xs)
  (if (null? xs)
      '()
      (if (p (car xs))
          (cons (car xs) (filter p (cdr xs)))
          (filter p (cdr xs)))))

(define (fold f acc xs)
  (if (null? xs)
      acc
      (fold f (f acc (car xs)) (cdr xs))))

(define (range-down i acc)
  (if (< i 0)
      acc
      (range-down (- i 1) (cons i acc))))

(define (range n)
  (range-down (- n 1) '()))

(define (make-adder n)
  (lambda (x) (+ n x)))

(fact 10)
(fib 15)
(map (lambda (x) (* x x)) (range 8))
(filter (lambda (x) (= (% x 2) 0)) (range 15))
(fold + 0 (range 51))
(let ((a 6) (b 7)) (* a b))
((make-adder 5) 37)
'(a b c)
(cons 1 '(2 3))
(car '(7 8))
(cdr '(7))
(null? '())
(list? '(1 2))
(= (list 1 2) '(1 2))
