Feature: Stack lifecycle
  After its first apply, a stack gets new revisions, fails, is fixed and is
  deleted. The stack health and the fleet record of its agent say what is
  true after each step. The scenario plays the agent with the agent's PAK.

  Background:
    Given the admin has created the generator "team-robin"
    And the admin has created the agent "prod-1" in cluster "cluster-a" for the generator "team-robin"
    And the admin has activated the agent "prod-1"
    And the generator "team-robin" has applied a folder as the stack "payments"
    And the admin has sent the stack "payments" to the agent "prod-1"

  Scenario: A changed folder gives the stack a new revision, and the agent serves it
    When the generator "team-robin" applies a changed folder as the stack "payments"
    Then the command succeeds
    And the stack "payments" has 2 revisions
    And the agent "prod-1" serves the latest revision of the stack "payments"

  Scenario: A stack whose revision fails reads failing
    When the agent "prod-1" reports the stack "payments" as failing
    Then the health of the stack "payments" is failing
    And the fleet record of the agent "prod-1" counts 1 failing record

  Scenario: A new revision that fixes the stack makes it read healthy
    Given the agent "prod-1" has reported the stack "payments" as failing
    When the generator "team-robin" applies a changed folder as the stack "payments"
    And the agent "prod-1" reports the stack "payments" as healthy
    Then the health of the stack "payments" is healthy
    And the fleet record of the agent "prod-1" counts 0 failing records

  # BROKKR-T-0422: `brokkr stack status --wait`.
  Scenario: The wait ends when the agent reports the latest revision healthy
    Given the agent "prod-1" has reported the stack "payments" as healthy
    When the generator "team-robin" waits for the stack "payments" to be healthy
    Then the wait says the stack is healthy on the agent "prod-1"

  # The stack health holds only the reports on the latest revision. The agent
  # that has the stack and no report on revision 2 is in pending_agents.
  Scenario: The wait does not count a healthy report on an older revision
    Given the agent "prod-1" has reported the stack "payments" as healthy
    And the generator "team-robin" has applied a changed folder as the stack "payments"
    When the generator "team-robin" waits at most 3 seconds for the stack "payments" to be healthy
    Then the wait times out and names the agent "prod-1" as pending
    When the agent "prod-1" reports the stack "payments" as healthy
    And the generator "team-robin" waits for the stack "payments" to be healthy
    Then the wait says the stack is healthy on the agent "prod-1"

  Scenario: The wait stops at once when the agent reports the latest revision failing
    Given the agent "prod-1" has reported the stack "payments" as failing
    When the generator "team-robin" waits at most 600 seconds for the stack "payments" to be healthy
    Then the wait stops at once and names the agent "prod-1" as failing

  Scenario: The wait for an agent that has not reported times out and names it
    When the generator "team-robin" waits at most 3 seconds for the stack "payments" to be healthy
    Then the wait times out and names the agent "prod-1" as pending

  Scenario: The wait stops at once when an agent that has the stack is paused
    When the admin pauses the agent "prod-1"
    And the generator "team-robin" waits at most 600 seconds for the stack "payments" to be healthy
    Then the wait stops at once and says the agent "prod-1" is inactive

  Scenario: A deleted stack leaves no failing and no degraded record
    Given the generator "team-robin" has applied a folder as the stack "ledger"
    And the admin has sent the stack "ledger" to the agent "prod-1"
    And the agent "prod-1" has reported the stack "payments" as failing
    And the agent "prod-1" has reported the stack "ledger" as degraded
    When the generator "team-robin" deletes the stack "payments"
    And the generator "team-robin" deletes the stack "ledger"
    Then the fleet record of the agent "prod-1" counts 0 failing records
    And the fleet record of the agent "prod-1" counts 0 degraded records
    And the deleted stack "payments" has no health

  Scenario: A deleted stack is not in the targets of its agent
    When the generator "team-robin" deletes the stack "payments"
    Then the targets of the agent "prod-1" do not name the deleted stack "payments"

  Scenario: The health of a revision of a deleted stack is not returned
    Given the agent "prod-1" has reported the stack "payments" as failing
    When the generator "team-robin" deletes the stack "payments"
    Then the last revision of the deleted stack "payments" has no health records

  Scenario: A late health report on a deleted stack is not kept
    Given the agent "prod-1" has reported the stack "payments" as failing
    When the generator "team-robin" deletes the stack "payments"
    And the agent "prod-1" reports the last revision of the deleted stack "payments" as degraded
    Then the last revision of the deleted stack "payments" has no degraded record
