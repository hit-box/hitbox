Feature: Logical Not Predicate Functionality

  Background:
    Given hitbox with policy
      ```yaml
      Enabled:
        ttl: 10s
      ```

  @logical @not
  Scenario: Not predicate - wrapped predicate matches - result is NoMatch
    Given request predicates
      ```yaml
      Not:
        Method: POST
      ```
    When execute request
      ```hurl
      POST http://localhost/v1/authors/robert-sheckley/books/new-book-test
      Content-Type: application/json
      {"title":"Test Book","description":"Test Description"}
      ```
    Then response status is 200
    And response header "X-Cache-Status" is "MISS"
    And cache has 0 records

  @logical @not
  Scenario: Not predicate - wrapped predicate doesn't match - result is Match
    Given request predicates
      ```yaml
      Not:
        Method: POST
      ```
    When execute request
      ```hurl
      GET http://localhost/v1/authors/robert-sheckley/books/victim-prime
      ```
    Then response status is 200
    And response header "X-Cache-Status" is "MISS"
    And cache has 1 records
    When execute request
      ```hurl
      GET http://localhost/v1/authors/robert-sheckley/books/victim-prime
      ```
    Then response status is 200
    And response header "X-Cache-Status" is "HIT"
